// SPDX-License-Identifier: GPL-3.0-only

mod debug_messenger;
mod device_pool;
mod dma_buf;
mod external_encoding;
mod foreign_producer;
mod headless_window;
mod memory_type;
mod produced_memory;
mod render_area_tiles;
mod spirv_val;
mod test_device;
mod uploaded_external_image;

pub use debug_messenger::{DebugMessenger, DebugMessengerError};
pub use device_pool::{
    PooledTestDevice, checkout_test_device, pipeline_cache_outlet, record_pipeline_cache_bytes,
    shared_pipeline_cache_bytes,
};
pub use dma_buf::{DmaBufGpuWriter, DmaBufWriteError, write_linear_dma_buf};
pub use external_encoding::ExternalEncoding;
pub use foreign_producer::{ForeignProducer, ForeignProducerError, ProducerStep};
pub use headless_window::{HeadlessWindow, HeadlessWindowWithAccess};
pub use lavashell_test_ash::{
    RelaxedOpKind, RelaxedPrecisionAudit, RelaxedPrecisionViolation, SizeQuery, SlotPool,
    SpirvValError, UnreadableSpirv, inspect_relaxed_precision, size_queries_in,
};
pub use memory_type::host_readable_memory_type;
pub use produced_memory::ProducedForeignMemory;
pub use render_area_tiles::open_test_device_reporting_render_area_tiles;
pub use spirv_val::validate_with_spirv_val;
pub use test_device::{TestDeviceError, open_test_device, sole_graphics_device};
pub use uploaded_external_image::upload_external_image;
