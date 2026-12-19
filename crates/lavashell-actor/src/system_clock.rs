// SPDX-License-Identifier: GPL-3.0-only
use crate::{Clock, Timeout, Waiter};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
pub struct SystemClock(Instant);

impl SystemClock {
    #[must_use]
    pub fn start() -> Self {
        Self(Instant::now())
    }

    #[must_use]
    pub const fn from_instant(origin: Instant) -> Self {
        Self(origin)
    }
}

impl Clock for SystemClock {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }

    fn waiter(
        &self,
        _deadlines_pass_by_themselves: Arc<dyn Fn() + Send + Sync>,
    ) -> Box<dyn Waiter> {
        Box::new(*self)
    }
}

impl Waiter for SystemClock {
    fn wait_until(&self, deadline: Option<Duration>) -> Timeout {
        Timeout::until(deadline, self.now())
    }
}

#[cfg(test)]
mod tests;
