// SPDX-License-Identifier: GPL-3.0-only
use lavashell_ids::{FastHashBuilder, UniqueId};
use std::collections::HashMap;

pub(super) struct HeldBuffers {
    counts: HashMap<UniqueId, usize, FastHashBuilder>,
}

impl HeldBuffers {
    pub(super) fn new() -> Self {
        Self {
            counts: HashMap::with_hasher(FastHashBuilder::new()),
        }
    }

    pub(super) fn hold(&mut self, buffers: &[UniqueId]) {
        for buffer in buffers {
            if let Some(count) = self.counts.get_mut(buffer) {
                *count += 1;
            } else {
                assert!(self.counts.insert(buffer.clone(), 1).is_none());
            }
        }
    }

    pub(super) fn release(&mut self, buffers: &[UniqueId]) {
        for buffer in buffers {
            let remove = if let Some(count) = self.counts.get_mut(buffer) {
                if *count <= 1 {
                    true
                } else {
                    *count -= 1;
                    false
                }
            } else {
                false
            };
            if remove {
                assert!(self.counts.remove(buffer).is_some());
            }
        }
    }

    pub(super) fn contains(&self, buffer: &UniqueId) -> bool {
        self.counts.get(buffer).is_some_and(|&holds| holds > 0)
    }

    pub(super) fn clear(&mut self) {
        self.counts.clear();
    }
}

#[cfg(test)]
mod tests;
