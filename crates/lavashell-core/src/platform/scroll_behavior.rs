// SPDX-License-Identifier: GPL-3.0-only
use super::ScrollPhysics;
use crate::scene::tree::StretchCurve;
use crate::scroll::{Kinetics, ScrollMotion, ScrollMotionError};
use crate::units::{Density, Dp, DpPerSecond};
use std::fmt;
use std::sync::{Arc, OnceLock};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollDragInput {
    pub offset: Dp,
    pub maximum: Dp,
    pub viewport: Dp,
    pub stretch_pull: f64,
    pub delta: Dp,
    pub physics: ScrollPhysics,
    pub density: Density,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollDragOutcome {
    pub offset: Dp,
    pub stretch_pull: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollReleaseInput {
    pub offset: Dp,
    pub maximum: Dp,
    pub viewport: Dp,
    pub stretch_pull: f64,
    pub velocity: DpPerSecond,
    pub physics: ScrollPhysics,
    pub density: Density,
}

#[derive(Clone, PartialEq)]
pub struct ScrollReleasePlan {
    pub offset: ScrollMotion,
    pub stretch: Option<StretchCurve>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollReplanInput {
    pub earlier_maximum: Dp,
    pub maximum: Dp,
    pub viewport: Dp,
    pub offset: Dp,
    pub target_offset: Dp,
    pub velocity: DpPerSecond,
    pub stretch_pull: f64,
    pub destretch_velocity: Option<DpPerSecond>,
    pub physics: ScrollPhysics,
    pub density: Density,
}

enum ReplanAction {
    Continue,
    Stop(Dp),
    Plan { within: Dp, velocity: DpPerSecond },
}

fn classify_replan(input: &ScrollReplanInput) -> ReplanAction {
    if input.offset.max(input.target_offset) <= input.maximum
        && input.target_offset < input.earlier_maximum
    {
        return ReplanAction::Continue;
    }
    let velocity = input.destretch_velocity.unwrap_or(input.velocity);
    let within = input.offset.clamp(Dp::ZERO, input.maximum);
    if input.offset > input.maximum && velocity >= DpPerSecond::ZERO {
        return ReplanAction::Stop(within);
    }
    ReplanAction::Plan { within, velocity }
}

pub trait ScrollBehavior: Send + Sync + 'static {
    fn drag(&self, input: ScrollDragInput) -> ScrollDragOutcome;

    fn release(&self, input: ScrollReleaseInput) -> Result<ScrollReleasePlan, ScrollMotionError>;

    fn replan(
        &self,
        input: ScrollReplanInput,
    ) -> Result<Option<ScrollReleasePlan>, ScrollMotionError> {
        match classify_replan(&input) {
            ReplanAction::Continue => Ok(None),
            ReplanAction::Stop(offset) => Ok(Some(ScrollReleasePlan {
                offset: ScrollMotion::Rest(offset),
                stretch: None,
            })),
            ReplanAction::Plan { within, velocity } => self
                .release(ScrollReleaseInput {
                    offset: within,
                    maximum: input.maximum,
                    viewport: input.viewport,
                    stretch_pull: if input.destretch_velocity.is_some() {
                        input.stretch_pull
                    } else {
                        0.0
                    },
                    velocity,
                    physics: input.physics,
                    density: input.density,
                })
                .map(Some),
        }
    }
}

static DEFAULT_SCROLL_BEHAVIOR: OnceLock<Arc<dyn ScrollBehavior>> = OnceLock::new();

#[derive(Clone)]
pub struct ScrollBehaviorHandle(Arc<dyn ScrollBehavior>);

impl ScrollBehaviorHandle {
    #[must_use]
    pub fn new(behavior: impl ScrollBehavior) -> Self {
        Self(Arc::new(behavior))
    }

    #[must_use]
    pub fn from_arc(behavior: Arc<dyn ScrollBehavior>) -> Self {
        Self(behavior)
    }

    #[must_use]
    pub fn as_behavior(&self) -> &dyn ScrollBehavior {
        self.0.as_ref()
    }
}

impl Default for ScrollBehaviorHandle {
    fn default() -> Self {
        Self(Arc::clone(
            DEFAULT_SCROLL_BEHAVIOR.get_or_init(|| Arc::new(StretchScrollBehavior)),
        ))
    }
}

impl fmt::Debug for ScrollBehaviorHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScrollBehaviorHandle")
            .finish_non_exhaustive()
    }
}

impl PartialEq for ScrollBehaviorHandle {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for ScrollBehaviorHandle {}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StretchScrollBehavior;

impl ScrollBehavior for StretchScrollBehavior {
    fn drag(&self, input: ScrollDragInput) -> ScrollDragOutcome {
        Kinetics::new(input.physics, input.density).drag(
            input.offset,
            input.stretch_pull,
            input.delta,
            input.maximum,
            input.viewport,
        )
    }

    fn release(&self, input: ScrollReleaseInput) -> Result<ScrollReleasePlan, ScrollMotionError> {
        Kinetics::new(input.physics, input.density).plan_release(
            input.offset,
            input.stretch_pull,
            input.velocity,
            input.maximum,
            input.viewport,
        )
    }

    fn replan(
        &self,
        input: ScrollReplanInput,
    ) -> Result<Option<ScrollReleasePlan>, ScrollMotionError> {
        match classify_replan(&input) {
            ReplanAction::Continue => Ok(None),
            ReplanAction::Stop(offset) => Ok(Some(ScrollReleasePlan {
                offset: ScrollMotion::Rest(offset),
                stretch: None,
            })),
            ReplanAction::Plan { within, velocity } => {
                let kinetics = Kinetics::new(input.physics, input.density);
                match input.destretch_velocity {
                    Some(velocity) => kinetics.plan_release(
                        within,
                        input.stretch_pull,
                        velocity,
                        input.maximum,
                        input.viewport,
                    ),
                    None => kinetics.plan_fling(within, velocity, input.maximum, input.viewport),
                }
                .map(Some)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::PlatformFacts;

    #[test]
    fn default_platform_facts_compare_equal_with_shared_scroll_behavior() {
        assert_eq!(PlatformFacts::default(), PlatformFacts::default());
        assert_eq!(
            ScrollBehaviorHandle::default(),
            ScrollBehaviorHandle::default()
        );
    }
}
