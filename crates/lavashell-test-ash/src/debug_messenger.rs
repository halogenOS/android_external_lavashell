// SPDX-License-Identifier: GPL-3.0-only
use ash::vk;
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Mutex, PoisonError};

pub struct DebugMessenger {
    utils: ash::ext::debug_utils::Instance,
    handle: vk::DebugUtilsMessengerEXT,
    errors: Box<Mutex<Vec<String>>>,
}

impl DebugMessenger {
    /// # Safety
    /// The instance enabled `VK_EXT_debug_utils`, is live and outlives the messenger.
    pub unsafe fn new(entry: &ash::Entry, instance: &ash::Instance) -> Result<Self, vk::Result> {
        let errors = Box::new(Mutex::new(Vec::new()));
        let info = vk::DebugUtilsMessengerCreateInfoEXT::default()
            .message_severity(vk::DebugUtilsMessageSeverityFlagsEXT::ERROR)
            .message_type(
                vk::DebugUtilsMessageTypeFlagsEXT::GENERAL
                    | vk::DebugUtilsMessageTypeFlagsEXT::VALIDATION
                    | vk::DebugUtilsMessageTypeFlagsEXT::PERFORMANCE,
            )
            .pfn_user_callback(Some(record_error))
            .user_data(
                std::ptr::from_ref::<Mutex<Vec<String>>>(&errors)
                    .cast_mut()
                    .cast(),
            );
        let utils = ash::ext::debug_utils::Instance::new(entry, instance);
        // SAFETY: ash 0.38 offers vkCreateDebugUtilsMessengerEXT only as an unsafe function. The caller guarantees that
        // the instance is live and enabled `VK_EXT_debug_utils`. The user data points into the box of errors, which the
        // messenger owns and drops only after it destroyed the messenger.
        let handle = unsafe { utils.create_debug_utils_messenger(&info, None) }?;
        Ok(Self {
            utils,
            handle,
            errors,
        })
    }

    #[must_use]
    pub fn errors(&self) -> Vec<String> {
        let errors = self.errors.lock().unwrap_or_else(PoisonError::into_inner);
        errors.clone()
    }

    #[must_use]
    pub fn take_errors(&self) -> Vec<String> {
        let mut errors = self.errors.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut *errors)
    }
}

impl Drop for DebugMessenger {
    fn drop(&mut self) {
        // SAFETY: ash 0.38 offers vkDestroyDebugUtilsMessengerEXT only as an unsafe function. The messenger was created
        // on the instance, which the caller of `new` keeps alive as long as the messenger.
        unsafe { self.utils.destroy_debug_utils_messenger(self.handle, None) };
    }
}

extern "system" fn record_error(
    _severity_is_always_error: vk::DebugUtilsMessageSeverityFlagsEXT,
    _every_type_is_recorded: vk::DebugUtilsMessageTypeFlagsEXT,
    data: *const vk::DebugUtilsMessengerCallbackDataEXT<'_>,
    errors: *mut c_void,
) -> vk::Bool32 {
    let recorded = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Vulkan calls this function with callback data that is valid for the call.
        let data = unsafe { data.as_ref() };
        // SAFETY: Vulkan calls this function only with the user data set in `DebugMessenger::new`, which points to the
        // box of errors that lives longer than the messenger.
        let errors = unsafe { errors.cast::<Mutex<Vec<String>>>().as_ref() };
        let (Some(data), Some(errors)) = (data, errors) else {
            return;
        };
        // SAFETY: The message of callback data is a null-terminated string valid for the call.
        let message = unsafe { data.message_as_c_str() }.map_or_else(String::new, |message| {
            message.to_string_lossy().into_owned()
        });
        errors
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(message);
    }));
    if recorded.is_err() {
        log::error!("recording a Vulkan error message panicked");
    }
    vk::FALSE
}
