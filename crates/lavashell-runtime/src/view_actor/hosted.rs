// SPDX-License-Identifier: GPL-3.0-only
use super::ViewActor;
use super::frames::finish_frame;
use crate::hosted_views::{Guest, Host};
use crate::view_actor::{Stopped, ViewError};
use lavashell_actor::Closed;
use lavashell_core::frame::FrameTime;
use lavashell_core::surface::SurfaceId;
use lavashell_core::view::frame_into_at;
use lavashell_platform::RenderedPlatform;

fn stopped(Closed: Closed) -> ViewError {
    ViewError::Stopped(Stopped::Scene)
}

impl<P: RenderedPlatform> ViewActor<P> {
    pub(super) fn compose_guests(
        &mut self,
        id: SurfaceId,
        timing: FrameTime,
    ) -> Result<(), ViewError> {
        let records = self.surfaces.records_mut();
        records.deliver_to_guests();
        records.provide_fresh_guest_locals();
        let hosted = records.hosted().clone();
        let accessibility_active = records.is_accessibility_active(id);
        let Some(view) = records.open_view(id) else {
            return Ok(());
        };
        let mut hosts = vec![(Host::Surface(id), hosted.guests_in(view))];
        while let Some((host, guests)) = hosts.pop() {
            for (guest, viewport) in guests {
                guest.set_host(host);
                if accessibility_active {
                    guest.set_accessibility_active(true);
                }
                let Some(mut sink) = self.actors.scene.grafted_sink(id, guest.namespace()) else {
                    continue;
                };
                let view = match guest.guest() {
                    Guest::View(view) => view,
                    Guest::Process(process) => {
                        process
                            .frame_into(viewport, timing, &mut sink)
                            .map_err(stopped)?;
                        continue;
                    }
                };
                let mut view = view.borrow_mut();
                let framed = frame_into_at(
                    &mut view,
                    viewport,
                    &mut self.shaper.surface(id),
                    timing,
                    &mut sink,
                );
                let observers = &mut self.observers;
                finish_frame(framed, true, |failures| {
                    observers.report_failures(id, failures);
                })?;
                hosts.push((Host::Hosted(guest.namespace()), hosted.guests_in(&view)));
            }
        }
        self.remove_ungrafted_namespaces(id);
        Ok(())
    }

    fn remove_ungrafted_namespaces(&mut self, id: SurfaceId) {
        let Some(grafted) = self.surfaces.records().grafted_within(id) else {
            return;
        };
        self.actors.scene.remove_ungrafted_namespaces(id, &grafted);
    }
}
