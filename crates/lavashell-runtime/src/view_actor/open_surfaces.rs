// SPDX-License-Identifier: GPL-3.0-only
use super::frames::{ComposedFrame, FinishedDrawing, StateCommit, ViewSurface};
use crate::background_blur::BackgroundBlur;
use crate::focus_grab::{self, FocusGrabs};
use crate::hosted_views::HostedViews;
use crate::panels::{
    ContentState, Panel, PanelFit, PanelFrames, PanelRecords, PanelRequests, PanelUpdate,
    Transaction,
};
use crate::scheduler::{FrameSequence, SchedulerInput, ViewState};
use crate::shape::{SurfaceShape, WindowShape};
use crate::surface_records::{self, SurfaceRecords};
use crate::view_actor::ViewError;
use lavashell_core::focus_grab::FocusGrab;
use lavashell_core::frame::FrameTime;
use lavashell_core::geometry::{ScaledViewport, Size, Viewport};
use lavashell_core::preferences::PreferenceOverrides;
use lavashell_core::surface::{ConfigureToken, SurfaceChange, SurfaceId, SurfaceState};
use lavashell_core::units::Density;
use lavashell_core::view::{TextMeasurer, View};
use lavashell_platform::{
    Capability, CommitOutcome, FocusGrabEvent, FocusGrabRequest, FrameOutcome, KeyboardMode,
    SurfaceContents, SurfaceEvent, SurfaceRequest,
};
use std::collections::{BTreeMap, BTreeSet};
use std::mem;
use std::time::Duration;

pub(super) struct Opening {
    pub(super) shape: Option<WindowShape>,
    pub(super) background_blur: Option<BackgroundBlur>,
    pub(super) accessible_name: Option<String>,
    pub(super) composition_order: i32,
}

pub(super) struct OpenSurfaces {
    records: SurfaceRecords,
    panels: PanelRecords,
    view_surfaces: BTreeMap<SurfaceId, ViewSurface>,
    focus_grabs: FocusGrabs,
    requests: Vec<SurfaceRequest>,
}

impl OpenSurfaces {
    pub(super) fn new(
        overrides: &PreferenceOverrides,
        offered: &BTreeSet<Capability>,
        hosted: HostedViews,
    ) -> Self {
        Self {
            records: SurfaceRecords::new(overrides, hosted),
            panels: PanelRecords::default(),
            view_surfaces: BTreeMap::new(),
            focus_grabs: FocusGrabs::new(offered),
            requests: Vec::new(),
        }
    }

    pub(super) fn records(&self) -> &SurfaceRecords {
        &self.records
    }

    pub(super) fn records_mut(&mut self) -> &mut SurfaceRecords {
        &mut self.records
    }

    pub(super) fn open(
        &mut self,
        view: View,
        size: Size,
        opening: Opening,
    ) -> Result<SurfaceId, surface_records::Error> {
        let id = (self.records).open(view, size, Density::ONE, opening.accessible_name)?;
        let surface = ViewSurface::new(
            SurfaceShape::new(opening.shape, opening.background_blur),
            opening.composition_order,
        );
        let _replaced_surface = self.view_surfaces.insert(id, surface);
        Ok(id)
    }

    pub(super) fn add_panel(
        &mut self,
        id: SurfaceId,
        panel: Panel,
        focus_grab: Option<FocusGrab>,
    ) -> Result<(), focus_grab::Error> {
        self.panels.open(id, panel);
        match focus_grab {
            Some(grab) => self.focus_grabs.open(id, grab),
            None => Ok(()),
        }
    }

    pub(super) fn handle_event(
        &mut self,
        id: SurfaceId,
        event: SurfaceEvent,
    ) -> Option<ConfigureToken> {
        let event = match event {
            SurfaceEvent::Configured {
                width,
                height,
                token,
                window,
            } => match self.panels.configured(id, width, height, token.as_ref()) {
                Some((width, height)) => SurfaceEvent::Configured {
                    width,
                    height,
                    token: None,
                    window,
                },
                None => SurfaceEvent::Configured {
                    width,
                    height,
                    token,
                    window,
                },
            },
            SurfaceEvent::PanelApplied(geometry) => {
                self.panels.applied_by_compositor(id, geometry);
                let _resized_view_waits_for_a_frame = self.fit_panel(id);
                return None;
            }
            event => event,
        };
        let acknowledged = match &event {
            SurfaceEvent::Configured {
                token: Some(token), ..
            } if self.records.is_open(id) => Some(token.clone()),
            _ => None,
        };
        self.requests.extend(self.records.handle(id, &event));
        acknowledged
    }

    pub(super) fn close(&mut self, id: SurfaceId) -> Option<SurfaceRequest> {
        self.records.close(id)
    }

    pub(super) fn close_all(&mut self) {
        let closed = (self.view_surfaces.keys()).filter_map(|&surface| self.records.close(surface));
        self.requests.extend(closed);
    }

    pub(super) fn queue_requests(&mut self, requests: impl IntoIterator<Item = SurfaceRequest>) {
        self.requests.extend(requests);
    }

    pub(super) fn take_requests(&mut self) -> Vec<SurfaceRequest> {
        mem::take(&mut self.requests)
    }

    pub(super) fn forget(&mut self, id: SurfaceId) -> Option<FocusGrabRequest> {
        self.panels.forget(id);
        let _closed_surface = self.view_surfaces.remove(&id);
        self.focus_grabs.forget(id)
    }

    pub(super) fn forget_window(&mut self, id: SurfaceId) {
        if let Some(surface) = self.view_surfaces.get_mut(&id) {
            surface.forget_window();
        }
    }

    pub(super) fn lose_contents(&mut self, id: SurfaceId) {
        if let Some(surface) = self.view_surfaces.get_mut(&id) {
            surface.lose_contents();
        }
    }

    pub(super) fn focus_grab_requests(&mut self) -> Vec<FocusGrabRequest> {
        self.focus_grabs.update(&self.panels, &self.records)
    }

    pub(super) fn handle_focus_grab(&mut self, event: FocusGrabEvent) {
        self.focus_grabs.handle(event);
    }

    pub(super) fn ids(&self) -> impl Iterator<Item = SurfaceId> {
        self.view_surfaces.keys().copied()
    }

    pub(super) fn composition_order(&self) -> Vec<SurfaceId> {
        let mut order: Vec<_> = (self.view_surfaces.iter())
            .map(|(&id, surface)| (surface.composition_order, id))
            .collect();
        order.sort_unstable();
        order.into_iter().map(|(_, id)| id).collect()
    }

    pub(super) fn first_configured_scaled_viewport(&self) -> Option<ScaledViewport> {
        let &id = (self.view_surfaces.keys()).find(|&&id| self.records.is_configured(id))?;
        self.records.open_scaled_viewport(id)
    }

    pub(super) fn wanted_frame(
        &self,
        id: SurfaceId,
        actions_queued: bool,
        now: Duration,
    ) -> Option<SchedulerInput> {
        let surface = self.view_surfaces.get(&id)?;
        if !self.records.is_open(id) {
            return None;
        }
        let state = if !self.records.is_configured(id) {
            ViewState::Unconfigured
        } else if self.panels.frames(id) == PanelFrames::Held {
            ViewState::AwaitsCompositorLayout
        } else if surface.needs_visual_frame(self.records.needs_compose(id))
            || actions_queued
            || self.panels.owes_acknowledgement(id)
        {
            ViewState::Changed
        } else if self.records.needs_slot_update(id, now) {
            ViewState::Slots
        } else {
            ViewState::Unchanged
        };
        Some(SchedulerInput::Wants {
            surface: id,
            view: state,
            deadline: self.records.next_deadline(id),
        })
    }

    pub(super) fn open_surface(
        &mut self,
        id: SurfaceId,
    ) -> Result<(&mut ViewSurface, ScaledViewport), ViewError> {
        (self.view_surfaces.get_mut(&id))
            .zip(self.records.open_scaled_viewport(id))
            .ok_or(ViewError::SurfaceNotOpen(id))
    }

    pub(super) fn open_view(&mut self, id: SurfaceId) -> Result<(&mut View, Viewport), ViewError> {
        let viewport = self.records.open_viewport(id);
        (self.records.open_view_mut(id))
            .zip(viewport)
            .ok_or(ViewError::SurfaceNotOpen(id))
    }

    pub(super) fn open_surface_and_view(
        &mut self,
        id: SurfaceId,
    ) -> Option<(&mut ViewSurface, &mut View)> {
        let surface = self.view_surfaces.get_mut(&id)?;
        let view = self.records.open_view_mut(id)?;
        Some((surface, view))
    }

    pub(super) fn configured_view_surface(&mut self, id: SurfaceId) -> Option<&mut ViewSurface> {
        let configured = self.records.is_configured(id);
        self.view_surfaces.get_mut(&id).filter(|_| configured)
    }

    pub(super) fn panel_geometry_change(&self, id: SurfaceId) -> Option<SurfaceChange> {
        self.panels.geometry_change(id)
    }

    pub(super) fn panel_requests(
        &self,
        id: SurfaceId,
        state: &SurfaceState,
    ) -> Option<PanelRequests> {
        self.panels.requests(id, state)
    }

    pub(super) fn panel_frames(&self, id: SurfaceId) -> PanelFrames {
        self.panels.frames(id)
    }

    pub(super) fn panel_answers_applied_box(&self, id: SurfaceId, size: Size) -> bool {
        self.panels.answers_applied_box(id, size)
    }

    pub(super) fn take_answered_configure(&mut self, id: SurfaceId) -> Option<SurfaceChange> {
        (self.panels.take_answered_configure(id)).map(SurfaceChange::Configure)
    }

    pub(super) fn abandon_frame(&mut self, id: SurfaceId) {
        if let Some((surface, view)) = self.open_surface_and_view(id) {
            surface.abandon_frame();
            view.invalidate();
        }
    }

    pub(super) fn measure_panel(
        &mut self,
        id: SurfaceId,
        text: &mut impl TextMeasurer,
    ) -> Result<(), ViewError> {
        let view = (self.records.open_view_mut(id)).ok_or(ViewError::SurfaceNotOpen(id))?;
        self.panels.measure(id, view, text)
    }

    pub(super) fn update_panel(&mut self, id: SurfaceId) -> Option<KeyboardMode> {
        self.panels.update(id)
    }

    pub(super) fn fit_panel(&mut self, id: SurfaceId) -> PanelFit {
        let resized = (self.records.open_viewport(id))
            .and_then(|viewport| self.panels.resized(id, viewport.size));
        match resized {
            Some(size) => {
                self.records.resize(id, size);
                PanelFit::Resized
            }
            None => PanelFit::Kept,
        }
    }

    pub(super) fn panel_updates(&mut self, now: Duration) -> Vec<(SurfaceId, PanelUpdate)> {
        let panels: Vec<_> = (self.view_surfaces.keys().copied())
            .filter(|&id| self.panels.get(id).is_some() && self.records.is_open(id))
            .collect();
        (panels.into_iter())
            .map(|id| (id, self.update_panel_transaction(id, now)))
            .collect()
    }

    fn update_panel_transaction(&mut self, id: SurfaceId, now: Duration) -> PanelUpdate {
        let keyboard = self.panels.update(id);
        let content = self.panel_content(id, now);
        let transaction = self.panels.transaction(id, content);
        if transaction == Transaction::NeedsFrame
            && let Some(view) = self.records.open_view_mut(id)
        {
            view.invalidate();
        }
        PanelUpdate {
            keyboard,
            transaction,
        }
    }

    fn panel_content(&self, id: SurfaceId, now: Duration) -> ContentState {
        if !self.records.is_configured(id) {
            return ContentState::Unconfigured;
        }
        let view_needs_frame = self.records.needs_visual_frame(id, now);
        let surface = self.view_surfaces.get(&id);
        let shown = (surface.zip(self.records.open_scaled_viewport(id))).is_some_and(
            |(surface, scaled_viewport)| {
                let size = scaled_viewport.viewport.size;
                !surface.needs_visual_frame(view_needs_frame)
                    && match surface.contents(scaled_viewport) {
                        SurfaceContents::Current | SurfaceContents::Unpreserved => true,
                        SurfaceContents::Outdated => false,
                    }
                    && self.panels.resized(id, size).is_none()
            },
        );
        if shown {
            ContentState::Current
        } else {
            ContentState::Stale
        }
    }

    pub(super) fn committed(
        &mut self,
        id: SurfaceId,
        outcome: CommitOutcome,
    ) -> Option<ComposedFrame> {
        let surface = self.view_surfaces.get_mut(&id)?;
        let StateCommit { composed, panel } = surface.finish_commit()?;
        if outcome == CommitOutcome::AwaitsFrame {
            self.panels.awaits_frame(id);
            if let Some(view) = self.records.open_view_mut(id) {
                view.invalidate();
            }
            return None;
        }
        let shown = composed.map(|frame| surface.panel_content(frame.viewport.size));
        match (shown, panel) {
            (Some(content), Some(requests)) => self.panels.shown(id, content, requests),
            (None, Some(requests)) => self.panels.committed(id, requests),
            (_, None) => {}
        }
        composed
    }

    pub(super) fn finish_compose(
        &mut self,
        id: SurfaceId,
        sequence: Option<FrameSequence>,
        at: Duration,
    ) {
        if let Some(surface) = self.view_surfaces.get_mut(&id) {
            surface.finish_compose(sequence, at);
        }
    }

    pub(super) fn rendered(
        &mut self,
        id: SurfaceId,
        scaled_viewport: ScaledViewport,
        contents: SurfaceContents,
        time: FrameTime,
        outcome: FrameOutcome,
    ) -> Option<FinishedDrawing> {
        let surface = self.configured_view_surface(id)?;
        let (finished, panel) = surface.finish_drawing(scaled_viewport, contents, time)?;
        let content = surface.panel_content(scaled_viewport.viewport.size);
        if outcome == FrameOutcome::Shown
            && let Some(requests) = panel
        {
            self.panels.shown(id, content, requests);
        }
        Some(finished)
    }
}

#[cfg(test)]
mod tests;
