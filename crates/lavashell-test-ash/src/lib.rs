// SPDX-License-Identifier: GPL-3.0-only

mod debug_messenger;
mod headless_surface;
mod slot_pool;
mod sole_graphics_device;
mod spirv_relaxed_precision;
mod spirv_size_queries;
mod spirv_val;

pub use debug_messenger::DebugMessenger;
pub use headless_surface::create_headless_surface;
pub use slot_pool::{PooledSlot, SlotPool};
pub use sole_graphics_device::{SoleDeviceError, sole_graphics_device};
pub use spirv_relaxed_precision::{
    RelaxedOpKind, RelaxedPrecisionAudit, RelaxedPrecisionViolation, inspect_relaxed_precision,
};
pub use spirv_size_queries::{SizeQuery, UnreadableSpirv, size_queries_in};
pub use spirv_val::{SpirvValError, validate_spirv_words};
