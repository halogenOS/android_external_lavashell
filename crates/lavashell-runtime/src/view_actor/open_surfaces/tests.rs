// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::panels::{KeyboardPolicy, PanelOptions};
use crate::test_error::{TestError, TestResult};
use crate::test_host::empty_view;
use lavashell_core::units::DpExt;
use lavashell_test_fixtures::NoText;

fn committing_panel() -> Result<(OpenSurfaces, SurfaceId), TestError> {
    let mut view = empty_view();
    let options = PanelOptions {
        keyboard: KeyboardPolicy::OnDemand,
        ..PanelOptions::default()
    };
    let panel = Panel::new(options, &mut view, &mut NoText)?;
    let mut surfaces = OpenSurfaces::new(
        &PreferenceOverrides::default(),
        &BTreeSet::new(),
        crate::test_host::closed_hosted_views(),
    );
    let opening = Opening {
        shape: None,
        background_blur: None,
        accessible_name: None,
        composition_order: 0,
    };
    let id = surfaces.open(view, Size::new(500.dp(), 40.dp()), opening)?;
    surfaces.panels.open(id, panel);
    let mut state = SurfaceState::default();
    if let Some(geometry) = surfaces.panel_geometry_change(id) {
        state.apply(geometry);
    }
    let requests = surfaces.panel_requests(id, &state);
    if let Some(surface) = surfaces.view_surfaces.get_mut(&id) {
        surface.start_commit(requests);
    }
    Ok((surfaces, id))
}

#[test]
fn a_state_commit_before_any_composed_frame_applies_the_panel_requests_and_leaves_input_off()
-> TestResult {
    let (mut surfaces, id) = committing_panel()?;
    assert!(surfaces.committed(id, CommitOutcome::Committed).is_none());
    let panel = surfaces.panels.get(id);
    assert!(panel.is_some_and(|panel| panel.keyboard_granted() && !panel.input_enabled()));
    Ok(())
}

#[test]
fn a_state_commit_that_awaits_a_frame_leaves_the_panel_requests_pending_and_asks_for_a_frame()
-> TestResult {
    let (mut surfaces, id) = committing_panel()?;
    assert!(surfaces.committed(id, CommitOutcome::AwaitsFrame).is_none());
    let panel = surfaces.panels.get(id);
    assert!(panel.is_some_and(|panel| !panel.keyboard_granted()));
    let view = (surfaces.records.open_view(id)).ok_or(TestError::Missing("the panel view"))?;
    assert!(view.needs_visual_frame());
    let transactions: Vec<_> = (surfaces
        .panel_updates(std::time::Duration::ZERO)
        .into_iter())
    .map(|(surface, update)| (surface, update.transaction))
    .collect();
    assert_eq!(transactions, vec![(id, Transaction::NeedsFrame)]);
    Ok(())
}

#[test]
fn an_unpreserved_drawn_panel_counts_as_current_panel_content() -> TestResult {
    let (mut surfaces, id) = committing_panel()?;
    assert!(
        surfaces
            .handle_event(
                id,
                SurfaceEvent::Configured {
                    width: Some(500.dp()),
                    height: Some(40.dp()),
                    token: None,
                    window: None,
                },
            )
            .is_none()
    );
    let scaled_viewport = surfaces
        .records
        .open_scaled_viewport(id)
        .ok_or(TestError::Missing("the configured viewport"))?;
    let (view, viewport) = surfaces.open_view(id)?;
    let mut scene = lavashell_test_fixtures::RecordedScene::default();
    let failures = lavashell_core::view::frame_into(view, viewport, &mut NoText, &mut scene)?;
    assert_eq!(failures.into_iter().count(), 0);

    assert!(
        surfaces
            .rendered(
                id,
                scaled_viewport,
                SurfaceContents::Outdated,
                FrameTime::default(),
                FrameOutcome::Shown,
            )
            .is_none()
    );
    assert_eq!(
        surfaces.panel_content(id, Duration::ZERO),
        ContentState::Stale
    );

    assert!(
        surfaces
            .rendered(
                id,
                scaled_viewport,
                SurfaceContents::Unpreserved,
                FrameTime::default(),
                FrameOutcome::Shown,
            )
            .is_none()
    );
    assert_eq!(
        surfaces.panel_content(id, Duration::ZERO),
        ContentState::Current
    );
    Ok(())
}
