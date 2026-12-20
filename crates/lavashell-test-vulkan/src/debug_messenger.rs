// SPDX-License-Identifier: GPL-3.0-only
use ash::vk;
use lavashell_vulkan::{ExtensionSet, Instance};
use std::sync::Arc;

#[derive(Debug, thiserror::Error)]
pub enum DebugMessengerError {
    #[error(transparent)]
    MissingExtension(#[from] lavashell_vulkan::Error),
    #[error("the Vulkan driver cannot create a debug messenger")]
    Create(#[source] vk::Result),
}

pub struct DebugMessenger {
    messages: lavashell_test_ash::DebugMessenger,
    _instance: Arc<Instance>,
}

impl DebugMessenger {
    pub fn new(instance: &Arc<Instance>) -> Result<Self, DebugMessengerError> {
        instance.require(&[ash::ext::debug_utils::NAME])?;
        // SAFETY: The instance enabled `VK_EXT_debug_utils`, as the check above shows. The returned value holds an
        // `Arc` of the instance in a field declared after the messenger, so the instance outlives it.
        let messages =
            unsafe { lavashell_test_ash::DebugMessenger::new(instance.entry(), instance.ash()) }
                .map_err(DebugMessengerError::Create)?;
        Ok(Self {
            messages,
            _instance: Arc::clone(instance),
        })
    }

    #[must_use]
    pub fn errors(&self) -> Vec<String> {
        self.messages.errors()
    }

    #[must_use]
    pub fn take_errors(&self) -> Vec<String> {
        self.messages.take_errors()
    }
}
